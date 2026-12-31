// Generated from Go's tests by a script; the rows are unchanged.
use super::DedupWindowsCase;

pub fn cases(f: &mut DedupWindowsCase) {
    // The deduplicator doesn't align flushes, so they happen at 00:01:00, 00:02:00, etc.

    // Samples arrive with a steady 20s lag, so every flush waits 20s for the late samples of the due window.
    // The sample pushed at 00:01:15 belongs to the window ending at 00:01:00,
    // so it must be deduplicated with the sample pushed at 00:00:30 and flushed at 00:01:20.
    // The sample pushed at 00:01:25 arrives after that flush, so it belongs to the next window
    // and must be deduplicated with the sample pushed at 00:02:10.
    f(
        &[("00:00:30", "00:00:10"), ("00:01:15", "00:00:55"), ("00:01:25", "00:01:05"), ("00:02:10", "00:01:55")],
        "00:02:40",
        &[("00:01:20", "00:00:55"), ("00:02:20", "00:01:55")],
        2,
    );

    // Samples without lag don't delay the flush at 00:01:00,
    // so the late sample arriving at 00:01:10 after the flush must be dropped as too old.
    // If no samples are accepted since the previous flush, the lag of dropped samples is used for the flush delay,
    // so the late sample arriving at 00:02:10 must be flushed with the window ending at 00:02:00 at 00:02:15.
    // See https://github.com/VictoriaMetrics/VictoriaMetrics/pull/11866
    f(
        &[("00:00:30", "00:00:30"), ("00:01:10", "00:00:55"), ("00:02:10", "00:01:55")],
        "00:02:40",
        &[("00:01:00", "00:00:30"), ("00:02:15", "00:01:55")],
        1,
    );

    // The flush delay is capped at 90% of the interval, so with a 59s lag the flush happens at 00:01:54,
    // and a sample arriving at 00:01:56 must be dropped as too old.
    // Stop before the next flush at 00:02:00, since the stop must not depend on the flush delay.
    f(&[("00:00:59", "00:00:00"), ("00:01:56", "00:00:59")], "00:01:58", &[("00:01:54", "00:00:00")], 1);
}
